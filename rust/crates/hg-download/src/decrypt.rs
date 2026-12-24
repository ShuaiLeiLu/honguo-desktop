//! CENC-AES-CTR MP4 decryption compatible with `deriveKey`, `decryptMp4Buffer`,
//! `decryptMp4File` in `src/native/hongguo.js` and the `decrypt-worker.cjs`
//! process boundary. FFmpeg content-key decryption is exposed through
//! `hg_media::ffmpeg::decrypt_content_key_file`.

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptError {
    pub code: String,
    pub message: String,
}

impl DecryptError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for DecryptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// FFmpeg-compatible Base64 decoder used by `deriveKey`.
pub fn av_base64_decode(input: &str) -> Vec<u8> {
    const TABLE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let mut vals = Vec::with_capacity(4);
        let mut ok = true;
        for j in 0..4 {
            let c = bytes[i + j];
            if let Some(v) = TABLE.as_bytes().iter().position(|x| *x == c) {
                vals.push(v as u32);
            } else {
                ok = false;
                break;
            }
        }
        if !ok {
            let mut value = 0u32;
            for v in &vals {
                value = (value << 6) | *v;
            }
            if vals.len() == 3 {
                out.push(((value >> 10) & 0xff) as u8);
                out.push(((value >> 2) & 0xff) as u8);
            } else if vals.len() == 2 {
                out.push(((value >> 4) & 0xff) as u8);
            }
            break;
        }
        let value = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push(((value >> 16) & 0xff) as u8);
        out.push(((value >> 8) & 0xff) as u8);
        out.push((value & 0xff) as u8);
        i += 4;
    }
    out
}

/// `spade_a` -> 16-byte AES key, matching `deriveKey` byte for byte.
pub fn derive_key(spade_a: &str) -> Option<Vec<u8>> {
    if spade_a.is_empty() {
        return None;
    }
    let buf = av_base64_decode(spade_a);
    let l = buf.len() as i64;
    if l < 3 {
        return None;
    }
    let key0 = (buf[0] ^ buf[1] ^ buf[2]) as i64;
    let x27 = key0 - 0x30;
    let w22 = l - key0 + 0x2f;
    if x27 < 2 || w22 < 2 || w22 > l - 1 {
        return None;
    }
    let mut x21: Vec<u8> = buf[1..1 + w22 as usize].to_vec();
    let mut w11: i64 = 0x55;
    let mut w12: i64 = 0xfa;
    let w10: i64 = 0xeb;
    for i in 0..x21.len() {
        let w13 = x21[i] as i64;
        let pc = (i as u32).count_ones() as i64;
        let w14 = if i & 1 == 0 { w12 } else { w11 };
        if i & 1 == 1 {
            w11 = w13;
        } else {
            w12 = w13;
        }
        let w13_xor = w14 ^ w13;
        let w14_sub = w10 - pc;
        x21[i] = ((w14_sub + w13_xor) & 0xff) as u8;
    }
    let c0 = x21[0] as i64;
    let hval = if (0x30..=0x39).contains(&c0) {
        c0 - 0x30
    } else if (0x61..=0x7a).contains(&c0) {
        c0 - 0x57
    } else {
        return None;
    };
    let w9 = w22 - hval;
    if w9 < 2 {
        return None;
    }
    let end = 1 + (w9 - 1) as usize;
    if end > x21.len() || end < 1 {
        return None;
    }
    let str_a = &x21[1..end];
    if str_a.len() != 32 || !str_a.iter().all(|b| b.is_ascii()) {
        return None;
    }
    let hex = std::str::from_utf8(str_a).ok()?;
    hex_decode(hex)
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn aes128_ecb_encrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>, DecryptError> {
    if key.len() != 16 || data.len() % 16 != 0 {
        return Err(DecryptError::new(
            "INVALID_KEY",
            "spade_a key length invalid",
        ));
    }
    let cipher = Aes128::new_from_slice(key)
        .map_err(|_| DecryptError::new("INVALID_KEY", "spade_a key length invalid"))?;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(16) {
        let mut block = aes::Block::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
    }
    Ok(out)
}

pub fn decrypt_cenc_sample(
    key: &[u8],
    nonce: &[u8],
    cipher_data: &[u8],
) -> Result<Vec<u8>, DecryptError> {
    if cipher_data.is_empty() {
        return Ok(Vec::new());
    }
    if nonce.len() < 8 {
        return Err(DecryptError::new("INVALID_NONCE", "invalid sample nonce"));
    }
    let blocks = (cipher_data.len() + 15) / 16;
    let mut full = vec![0u8; blocks * 16];
    for k in 0..blocks {
        full[k * 16..k * 16 + 8].copy_from_slice(&nonce[..8]);
        let counter = (k as u64).to_be_bytes();
        full[k * 16 + 8..k * 16 + 16].copy_from_slice(&counter);
    }
    let keystream = aes128_ecb_encrypt(key, &full)?;
    let mut plain = Vec::with_capacity(cipher_data.len());
    for (i, b) in cipher_data.iter().enumerate() {
        plain.push(*b ^ keystream[i]);
    }
    Ok(plain)
}

#[derive(Debug, Clone)]
struct BoxNode {
    typ: [u8; 4],
    off: usize,
    size: usize,
    hdr: usize,
    children: Option<Vec<BoxNode>>,
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, DecryptError> {
    data.get(off..off + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| DecryptError::new("MP4_PARSE", "MP4 数据不完整"))
}

fn read_u64(data: &[u8], off: usize) -> Result<u64, DecryptError> {
    data.get(off..off + 8)
        .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
        .ok_or_else(|| DecryptError::new("MP4_PARSE", "MP4 数据不完整"))
}

fn typ_name(typ: &[u8; 4]) -> String {
    String::from_utf8_lossy(typ).into_owned()
}

const CONTAINER_TYPES: [&str; 10] = [
    "moov", "trak", "mdia", "minf", "stbl", "edts", "dinf", "udta", "meta", "sinf",
];

fn parse_boxes(data: &[u8], start: usize, end: usize) -> Vec<BoxNode> {
    let mut boxes = Vec::new();
    let mut off = start;
    while off + 8 <= end {
        let Ok(size32) = read_u32(data, off) else {
            break;
        };
        let mut size = size32 as u64;
        let typ: [u8; 4] = [data[off + 4], data[off + 5], data[off + 6], data[off + 7]];
        let mut hdr = 8usize;
        if size == 1 {
            let Ok(big) = read_u64(data, off + 8) else {
                break;
            };
            size = big;
            hdr = 16;
        } else if size == 0 {
            size = (end - off) as u64;
        }
        if size < hdr as u64 || (size as u128) + (off as u128) > end as u128 {
            break;
        }
        let size = size as usize;
        let children = if CONTAINER_TYPES.contains(&typ_name(&typ).as_str()) {
            Some(parse_boxes(data, off + hdr, off + size))
        } else {
            None
        };
        boxes.push(BoxNode {
            typ,
            off,
            size,
            hdr,
            children,
        });
        off += size;
    }
    boxes
}

fn clone_box(b: &BoxNode) -> BoxNode {
    BoxNode {
        typ: b.typ,
        off: b.off,
        size: b.size,
        hdr: b.hdr,
        children: b
            .children
            .as_ref()
            .map(|list| list.iter().map(clone_box).collect()),
    }
}

fn prune_box(b: &mut BoxNode) {
    let Some(children) = b.children.as_mut() else {
        return;
    };
    children.retain(|c| {
        !matches!(
            typ_name(&c.typ).as_str(),
            "senc" | "saio" | "saiz" | "sgpd" | "sbgp"
        )
    });
    for child in children.iter_mut() {
        prune_box(child);
    }
}

fn walk_children<'a>(box_node: &'a BoxNode, out: &mut Vec<&'a BoxNode>) {
    if let Some(children) = &box_node.children {
        for child in children {
            out.push(child);
            walk_children(child, out);
        }
    }
}

fn rebuild_moov(
    data: &mut Vec<u8>,
    moov_off: usize,
    moov_size: usize,
    top: &[BoxNode],
) -> Result<Vec<u8>, DecryptError> {
    let moov_box = top
        .iter()
        .find(|b| &b.typ == b"moov")
        .ok_or_else(|| DecryptError::new("MP4_PARSE", "no moov box"))?;
    let mut tree = clone_box(moov_box);
    prune_box(&mut tree);
    let mut all: Vec<&BoxNode> = Vec::new();
    walk_children(&tree, &mut all);
    let mut patches: std::collections::HashMap<usize, Vec<u8>> = std::collections::HashMap::new();
    for b in &all {
        if &b.typ != b"stsd" {
            continue;
        }
        let content = b.off + 8;
        let count = read_u32(data, content + 4)? as usize;
        let mut p = content + 8;
        let mut entries: Vec<Vec<u8>> = Vec::with_capacity(count);
        for _ in 0..count {
            let esize = read_u32(data, p)? as usize;
            if esize < 8 || p + esize > data.len() {
                return Err(DecryptError::new("MP4_PARSE", "MP4 数据不完整"));
            }
            let etyp = [data[p + 4], data[p + 5], data[p + 6], data[p + 7]];
            if &etyp == b"encv" || &etyp == b"enca" {
                let hdr_size = if &etyp == b"encv" { 78usize } else { 28usize };
                let children = parse_boxes(data, p + 8 + hdr_size, p + esize);
                let mut new_type: [u8; 4] = *b"mp4a";
                if &etyp == b"encv" {
                    let sinf = children.iter().find(|c| &c.typ == b"sinf");
                    let frma = sinf.and_then(|s| {
                        parse_boxes(data, s.off + s.hdr, s.off + s.size)
                            .into_iter()
                            .find(|c| &c.typ == b"frma")
                    });
                    let original = frma
                        .as_ref()
                        .filter(|f| f.size == f.hdr + 4)
                        .and_then(|f| data.get(f.off + f.hdr..f.off + f.hdr + 4))
                        .map(|b| [b[0], b[1], b[2], b[3]]);
                    let avc = children.iter().any(|c| &c.typ == b"avcC");
                    let hevc = children.iter().any(|c| &c.typ == b"hvcC");
                    let derived = original.unwrap_or_else(|| {
                        if avc && !hevc {
                            *b"avc1"
                        } else if hevc && !avc {
                            *b"hvc1"
                        } else {
                            [0, 0, 0, 0]
                        }
                    });
                    let name = typ_name(&derived);
                    let valid = ["avc1", "avc3", "hvc1", "hev1"].contains(&name.as_str());
                    let is_avc = name.starts_with("avc");
                    if !valid || (is_avc && (!avc || hevc)) || (!is_avc && (!hevc || avc)) {
                        return Err(DecryptError::new(
                            "MP4_CODEC",
                            "无法确定加密视频的原始编码（codec），请更换片源重试。",
                        ));
                    }
                    new_type = derived;
                }
                let mut entry = vec![0u8; 8 + hdr_size];
                entry[4..8].copy_from_slice(&new_type);
                if let Some(src) = data.get(p + 8..p + 8 + hdr_size) {
                    entry[8..].copy_from_slice(src);
                }
                let mut extra: Vec<u8> = Vec::new();
                for child in &children {
                    if &child.typ != b"sinf" {
                        if let Some(slice) = data.get(child.off..child.off + child.size) {
                            extra.extend_from_slice(slice);
                        }
                    }
                }
                entry.extend_from_slice(&extra);
                let len = entry.len() as u32;
                entry[0..4].copy_from_slice(&len.to_be_bytes());
                entries.push(entry);
            } else {
                entries.push(data[p..p + esize].to_vec());
            }
            p += esize;
        }
        let mut stsd_hdr = vec![0u8; 16];
        if let Some(src) = data.get(b.off..content + 8) {
            let copy = src.len().min(16);
            stsd_hdr[..copy].copy_from_slice(&src[..copy]);
        }
        let entry_count = entries.len() as u32;
        stsd_hdr[12..16].copy_from_slice(&entry_count.to_be_bytes());
        let mut full = stsd_hdr;
        for entry in entries {
            full.extend_from_slice(&entry);
        }
        let len = full.len() as u32;
        full[0..4].copy_from_slice(&len.to_be_bytes());
        patches.insert(b.off, full);
    }
    fn serialize(
        node: &BoxNode,
        data: &[u8],
        patches: &std::collections::HashMap<usize, Vec<u8>>,
    ) -> Result<Vec<u8>, DecryptError> {
        if node.children.is_none() {
            if let Some(patch) = patches.get(&node.off) {
                return Ok(patch.clone());
            }
            return data
                .get(node.off..node.off + node.size)
                .map(|slice| slice.to_vec())
                .ok_or_else(|| DecryptError::new("MP4_PARSE", "MP4 数据不完整"));
        }
        let mut body = Vec::new();
        for child in node.children.as_ref().unwrap() {
            body.extend_from_slice(&serialize(child, data, patches)?);
        }
        let mut hdr = vec![0u8; node.hdr];
        if let Some(src) = data.get(node.off..node.off + node.hdr) {
            hdr.copy_from_slice(src);
        }
        if node.hdr == 8 {
            let size = (8 + body.len()) as u32;
            hdr[0..4].copy_from_slice(&size.to_be_bytes());
        } else {
            hdr[0..4].copy_from_slice(&1u32.to_be_bytes());
            let size = (16 + body.len()) as u64;
            hdr[8..16].copy_from_slice(&size.to_be_bytes());
        }
        let mut out = hdr;
        out.extend_from_slice(&body);
        Ok(out)
    }
    let first = serialize(&tree, data, &patches)?;
    let delta = moov_size as i64 - first.len() as i64;
    for b in &all {
        if &b.typ != b"stco" {
            continue;
        }
        let nc = read_u32(data, b.off + 12)? as usize;
        for i in 0..nc {
            let at = b.off + 16 + i * 4;
            let value = read_u32(data, at)? as i64;
            if value >= (moov_off + moov_size) as i64 {
                let adjusted = (value - delta).max(0) as u32;
                data[at..at + 4].copy_from_slice(&adjusted.to_be_bytes());
            }
        }
    }
    serialize(&tree, data, &patches)
}

struct TrackInfo {
    sizes: Vec<usize>,
    offs: Vec<usize>,
    ivs: Vec<[u8; 8]>,
    #[allow(dead_code)]
    stco: usize,
}

fn collect_walk<'a>(boxes: &'a [BoxNode], out: &mut Vec<&'a BoxNode>) {
    // Post-order walk matching the original generator: children first, then self.
    for b in boxes {
        if let Some(children) = &b.children {
            collect_walk(children, out);
        }
        out.push(b);
    }
}

fn find_child<'a>(boxes: Option<&'a Vec<BoxNode>>, typ: &[u8; 4]) -> Option<&'a BoxNode> {
    boxes.and_then(|list| list.iter().find(|b| &b.typ == typ))
}

pub fn decrypt_mp4_buffer(data: &mut Vec<u8>, key: &[u8]) -> Result<Vec<u8>, DecryptError> {
    let total = data.len();
    let top = parse_boxes(data, 0, total);
    let moov = top
        .iter()
        .find(|b| &b.typ == b"moov")
        .cloned()
        .ok_or_else(|| DecryptError::new("MP4_PARSE", "no moov box found in MP4"))?;
    let mut walked: Vec<&BoxNode> = Vec::new();
    collect_walk(&top, &mut walked);
    let stbls: Vec<&BoxNode> = walked
        .iter()
        .filter(|b| &b.typ == b"stbl")
        .cloned()
        .collect();
    let mut track_info: Vec<TrackInfo> = Vec::new();
    for stbl in stbls {
        let stsz = find_child(stbl.children.as_ref(), b"stsz");
        let stco = find_child(stbl.children.as_ref(), b"stco");
        let stsc = find_child(stbl.children.as_ref(), b"stsc");
        let senc = find_child(stbl.children.as_ref(), b"senc");
        let (Some(stsz), Some(stco), Some(stsc)) = (stsz, stco, stsc) else {
            continue;
        };
        let ss = read_u32(data, stsz.off + 12)? as usize;
        let n = read_u32(data, stsz.off + 16)? as usize;
        let sizes: Vec<usize> = if ss == 0 {
            let mut list = Vec::with_capacity(n);
            for i in 0..n {
                list.push(read_u32(data, stsz.off + 20 + i * 4)? as usize);
            }
            list
        } else {
            vec![ss; n]
        };
        let nc = read_u32(data, stco.off + 12)? as usize;
        let mut chunk_offs = Vec::with_capacity(nc);
        for i in 0..nc {
            chunk_offs.push(read_u32(data, stco.off + 16 + i * 4)? as usize);
        }
        let ns = read_u32(data, stsc.off + 12)? as usize;
        let mut stsc_tab: Vec<(usize, usize, usize)> = Vec::with_capacity(ns);
        for i in 0..ns {
            stsc_tab.push((
                read_u32(data, stsc.off + 16 + i * 12)? as usize,
                read_u32(data, stsc.off + 20 + i * 12)? as usize,
                read_u32(data, stsc.off + 24 + i * 12)? as usize,
            ));
        }
        let mut ivs: Vec<[u8; 8]> = Vec::new();
        if let Some(senc) = senc {
            let sc = read_u32(data, senc.off + 12)? as usize;
            for i in 0..sc {
                let at = senc.off + 16 + i * 8;
                let slice = data
                    .get(at..at + 8)
                    .ok_or_else(|| DecryptError::new("MP4_PARSE", "MP4 数据不完整"))?;
                let mut iv = [0u8; 8];
                iv.copy_from_slice(slice);
                ivs.push(iv);
            }
        }
        let mut chunk_spc: std::collections::HashMap<usize, usize> =
            std::collections::HashMap::new();
        for (i, &(fc, spc, _)) in stsc_tab.iter().enumerate() {
            let nxt = if i + 1 < stsc_tab.len() {
                stsc_tab[i + 1].0
            } else {
                nc + 1
            };
            if fc == 0 {
                continue;
            }
            for ci in (fc - 1)..nxt.saturating_sub(1) {
                chunk_spc.insert(ci, spc);
            }
        }
        let mut sample_offs = Vec::new();
        let mut si = 0usize;
        for ci in 0..nc {
            let mut off = chunk_offs[ci];
            let spc = *chunk_spc.get(&ci).unwrap_or(&1);
            for _ in 0..spc {
                if si >= n {
                    break;
                }
                sample_offs.push(off);
                off += sizes[si];
                si += 1;
            }
        }
        track_info.push(TrackInfo {
            sizes,
            offs: sample_offs,
            ivs,
            stco: stco.off,
        });
    }
    for ti in &track_info {
        for i in 0..ti.offs.len() {
            let off = ti.offs[i];
            let sz = ti.sizes.get(i).copied().unwrap_or(0);
            if off + sz > total || i >= ti.ivs.len() {
                continue;
            }
            let cipher = data[off..off + sz].to_vec();
            let plain = decrypt_cenc_sample(key, &ti.ivs[i], &cipher)?;
            data[off..off + sz].copy_from_slice(&plain);
        }
    }
    let new_moov = rebuild_moov(data, moov.off, moov.size, &top)?;
    let mut out: Vec<u8> = Vec::with_capacity(total);
    let mut off = 0usize;
    while off + 8 <= total {
        let size32 = read_u32(data, off)? as u64;
        let typ: [u8; 4] = [data[off + 4], data[off + 5], data[off + 6], data[off + 7]];
        let mut size = size32;
        let hdr = 8usize;
        if size == 1 {
            if off + 16 > total {
                break;
            }
            size = read_u64(data, off + 8)?;
        } else if size == 0 {
            size = (total - off) as u64;
        }
        if size < hdr as u64 || (size as u128) + (off as u128) > total as u128 {
            break;
        }
        let size = size as usize;
        if &typ == b"moov" {
            out.extend_from_slice(&new_moov);
        } else {
            out.extend_from_slice(&data[off..off + size]);
        }
        off += size;
    }
    Ok(out)
}

pub fn decrypt_mp4_file(
    src: &Path,
    dst: &Path,
    key: &[u8],
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), DecryptError> {
    let cancelled = || {
        cancel
            .as_ref()
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(false)
    };
    if cancelled() {
        return Err(DecryptError::new("ERR_CANCELED", "已取消"));
    }
    let mut data = fs::read(src).map_err(|e| DecryptError::new("FS_ERROR", e.to_string()))?;
    if cancelled() {
        return Err(DecryptError::new("ERR_CANCELED", "已取消"));
    }
    let out = decrypt_mp4_buffer(&mut data, key)?;
    if cancelled() {
        return Err(DecryptError::new("ERR_CANCELED", "已取消"));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)
        .map_err(|e| DecryptError::new("FS_ERROR", e.to_string()))?;
    file.write_all(&out)
        .map_err(|e| DecryptError::new("FS_ERROR", e.to_string()))?;
    file.flush()
        .map_err(|e| DecryptError::new("FS_ERROR", e.to_string()))?;
    Ok(())
}

/// Mirrors `decryptInWorker`: rejects a pre-cancelled request, runs the
/// decrypt synchronously on this worker path and reports cancellation/errors.
pub fn decrypt_in_worker_file(
    src: &Path,
    dst: &Path,
    key: &[u8],
    cancel: Option<Arc<AtomicBool>>,
) -> Result<(), DecryptError> {
    decrypt_mp4_file(src, dst, key, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn box_bytes(typ: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let body_len: usize = parts.iter().map(|p| p.len()).sum();
        let mut out = Vec::with_capacity(body_len + 8);
        out.extend_from_slice(&((body_len + 8) as u32).to_be_bytes());
        out.extend_from_slice(typ);
        for part in parts {
            out.extend_from_slice(part);
        }
        out
    }

    fn encrypted_container(format: Option<&str>, configs: &[&str], entry_type: &str) -> Vec<u8> {
        let hdr_len = if entry_type == "encv" { 78 } else { 28 };
        let mut parts: Vec<Vec<u8>> = vec![vec![0u8; hdr_len]];
        for cfg in configs {
            parts.push(box_bytes(
                cfg.as_bytes().try_into().unwrap(),
                &[&[1, 2, 3, 4]],
            ));
        }
        let mut sinf_parts: Vec<Vec<u8>> = Vec::new();
        if let Some(format) = format {
            sinf_parts.push(box_bytes(b"frma", &[format.as_bytes()]));
        }
        parts.push(box_bytes(
            b"sinf",
            &sinf_parts.iter().map(|p| p.as_slice()).collect::<Vec<_>>(),
        ));
        let entry = box_bytes(
            entry_type.as_bytes().try_into().unwrap(),
            &parts.iter().map(|p| p.as_slice()).collect::<Vec<_>>(),
        );
        let mut count = vec![0u8; 8];
        count[4..8].copy_from_slice(&1u32.to_be_bytes());
        let stsd = box_bytes(b"stsd", &[&count, &entry]);
        let stbl = box_bytes(b"stbl", &[&stsd]);
        let minf = box_bytes(b"minf", &[&stbl]);
        let mdia = box_bytes(b"mdia", &[&minf]);
        let trak = box_bytes(b"trak", &[&mdia]);
        box_bytes(b"moov", &[&trak])
    }

    fn restored_entry(
        format: Option<&str>,
        configs: &[&str],
        entry_type: &str,
    ) -> (String, Vec<u8>) {
        let mut bytes = encrypted_container(format, configs, entry_type);
        let out = decrypt_mp4_buffer(&mut bytes, &[0u8; 16]).unwrap();
        let pos = out.windows(4).position(|w| w == b"stsd").unwrap();
        assert!(!out.windows(4).any(|w| w == b"sinf"));
        let entry_size = u32::from_be_bytes(out[pos + 12..pos + 16].try_into().unwrap()) as usize;
        assert_eq!(entry_size, out.len() - (pos + 12));
        let codec = String::from_utf8_lossy(&out[pos + 16..pos + 20]).into_owned();
        (codec, out)
    }

    #[test]
    fn synthetic_encrypted_samples_restore_avc_hevc_codecs_and_reject_ambiguity() {
        for (format, config) in [
            ("avc1", "avcC"),
            ("avc3", "avcC"),
            ("hvc1", "hvcC"),
            ("hev1", "hvcC"),
        ] {
            let (codec, out) = restored_entry(Some(format), &[config], "encv");
            assert_eq!(codec, format);
            assert!(out.windows(4).any(|w| w == config.as_bytes()));
        }
        assert_eq!(restored_entry(None, &["avcC"], "encv").0, "avc1");
        assert_eq!(restored_entry(None, &["hvcC"], "encv").0, "hvc1");
        assert_eq!(restored_entry(Some("mp4a"), &["esds"], "enca").0, "mp4a");
        for (format, configs) in [
            (None, vec![]),
            (None, vec!["avcC", "hvcC"]),
            (Some("avc1"), vec!["hvcC"]),
            (Some("hvc1"), vec!["avcC"]),
            (Some("av01"), vec!["av1C"]),
        ] {
            let mut bytes = encrypted_container(format, &configs, "encv");
            let err = decrypt_mp4_buffer(&mut bytes, &[0u8; 16]).unwrap_err();
            assert!(err.message.contains("codec") || err.message.contains("编码"));
        }
    }

    #[test]
    fn cenc_sample_matches_fixed_vector_and_rejects_short_nonce() {
        let key = hex_decode("00112233445566778899aabbccddeeff").unwrap();
        let nonce = hex_decode("0102030405060708").unwrap();
        let cipher = hex_decode("c91eea516fe66e310b54d92459492fbf31").unwrap();
        let plain = decrypt_cenc_sample(&key, &nonce, &cipher).unwrap();
        assert_eq!(plain, b"hello cenc world!");
        assert!(decrypt_cenc_sample(&key, &[1, 2], &cipher).is_err());
        assert_eq!(
            decrypt_cenc_sample(&key, &nonce, &[]).unwrap(),
            Vec::<u8>::new()
        );
        assert!(aes128_ecb_encrypt(&key[..15], &[0u8; 16]).is_err());
    }

    #[test]
    fn decrypts_sample_bytes_and_strips_encryption_boxes_from_real_stbl_layout() {
        // Build a small encrypted MP4 with one sample in one chunk and one senc entry.
        let key = [0u8; 16];
        let nonce = [1u8; 8];
        let plain = b"sample-data-1234".to_vec();
        let cipher = {
            let mut enc = Vec::new();
            // XOR plaintext with ECB keystream to produce the encrypted sample.
            let mut full = vec![0u8; 16];
            full[..8].copy_from_slice(&nonce);
            let ks = aes128_ecb_encrypt(&key, &full).unwrap();
            for (i, b) in plain.iter().enumerate() {
                enc.push(b ^ ks[i]);
            }
            enc
        };
        // Layout: ftyp(16) mdat(hdr 8 + 32) moov(...). Offsets are relative to file start:
        // ftyp: 0..16; mdat payload starts at 24.
        let sample_off: u32 = 24;
        let ftyp = box_bytes(b"ftyp", &[b"isom", &[0u8; 4]]);
        let mdat = box_bytes(b"mdat", &[&cipher]);
        let mut stsz_body = vec![0u8; 12];
        stsz_body[0..4].copy_from_slice(&0u32.to_be_bytes());
        stsz_body[4..8].copy_from_slice(&0u32.to_be_bytes()); // sample_size = 0
        stsz_body[8..12].copy_from_slice(&1u32.to_be_bytes()); // count 1
        let mut sample_size = plain.len() as u32;
        stsz_body.extend_from_slice(&sample_size.to_be_bytes());
        let _ = &mut sample_size;
        let stsz = box_bytes(b"stsz", &[&stsz_body]);
        let mut stco_body = vec![0u8; 8];
        stco_body[0..4].copy_from_slice(&0u32.to_be_bytes());
        stco_body[4..8].copy_from_slice(&1u32.to_be_bytes());
        stco_body.extend_from_slice(&sample_off.to_be_bytes());
        let stco = box_bytes(b"stco", &[&stco_body]);
        let mut stsc_body = vec![0u8; 8];
        stsc_body[0..4].copy_from_slice(&0u32.to_be_bytes());
        stsc_body[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // samples_per_chunk
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // sample_desc_index
        let stsc = box_bytes(b"stsc", &[&stsc_body]);
        let mut senc_body = vec![0u8; 8];
        senc_body[0..4].copy_from_slice(&0u32.to_be_bytes());
        senc_body[4..8].copy_from_slice(&1u32.to_be_bytes());
        senc_body.extend_from_slice(&nonce);
        let senc = box_bytes(b"senc", &[&senc_body]);
        let mut count = vec![0u8; 8];
        count[4..8].copy_from_slice(&1u32.to_be_bytes());
        let entry = box_bytes(
            b"encv",
            &[&vec![0u8; 78], &box_bytes(b"avcC", &[&[1, 2, 3, 4]])],
        );
        let stsd = box_bytes(b"stsd", &[&count, &entry]);
        let stbl = box_bytes(b"stbl", &[&stsd, &stsz, &stco, &stsc, &senc]);
        let minf = box_bytes(b"minf", &[&stbl]);
        let mdia = box_bytes(b"mdia", &[&minf]);
        let trak = box_bytes(b"trak", &[&mdia]);
        let moov = box_bytes(b"moov", &[&trak]);
        let mut file = Vec::new();
        file.extend_from_slice(&ftyp);
        file.extend_from_slice(&mdat);
        file.extend_from_slice(&moov);
        let original_ftyp_len = ftyp.len();
        assert_eq!(sample_off as usize, original_ftyp_len + 8);
        let out = decrypt_mp4_buffer(&mut file, &key).unwrap();
        let mdat_pos = out.windows(4).position(|w| w == b"mdat").unwrap() - 4;
        let payload = &out[mdat_pos + 8..mdat_pos + 8 + plain.len()];
        assert_eq!(payload, plain.as_slice());
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("senc"));
        assert!(text.contains("avc1"));
        // Ensure stco still points at the sample after the smaller moov shifts absolute offsets.
        let stco_pos = out.windows(4).position(|w| w == b"stco").unwrap();
        let size_off = u32::from_be_bytes(out[stco_pos + 12..stco_pos + 16].try_into().unwrap());
        assert_eq!(size_off as usize, original_ftyp_len + 8);
    }

    #[test]
    fn derives_spade_key_and_reports_missing_moov() {
        // Construct a spade key from the original algorithm's inverse is hard;
        // assert malformed inputs fail safely and no panics occur.
        assert!(derive_key("").is_none());
        assert!(derive_key("AA").is_none());
        let mut not_mp4 = b"not an mp4".to_vec();
        assert_eq!(
            decrypt_mp4_buffer(&mut not_mp4, &[0u8; 16])
                .unwrap_err()
                .message,
            "no moov box found in MP4"
        );
        let _ = json!({"ok": true});
    }
}
