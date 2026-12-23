//! Block LRU media stream cache compatible with `src/native/media-stream-cache.js`.

use crate::casting::AbortSignal;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

pub const DEFAULT_BLOCK_SIZE: usize = 512 * 1024;
pub const DEFAULT_MAX_BYTES: usize = 96 * 1024 * 1024;
pub const DEFAULT_CONCURRENCY: usize = 3;
pub const DEFAULT_WARM_BLOCKS: usize = 2;
pub const DEFAULT_RACE_TIMEOUT_MS: u64 = 4000;

pub fn parse_content_range(header: &str) -> Option<Value> {
    let re = Regex::new(r"(?i)^bytes\s+(\d+)-(\d+)/(\d+|\*)$").unwrap();
    let trimmed = header.trim();
    let caps = re.captures(trimmed)?;
    let start: u64 = caps[1].parse().ok()?;
    let end: u64 = caps[2].parse().ok()?;
    let total: Option<u64> = if &caps[3] == "*" {
        None
    } else {
        caps[3].parse().ok()
    };
    if end < start {
        return None;
    }
    if let Some(total) = total {
        if total == 0 || end >= total {
            return None;
        }
        return Some(json!({"start": start, "end": end, "total": total}));
    }
    Some(json!({"start": start, "end": end, "total": Value::Null}))
}

pub fn parse_byte_range(range_header: Option<&str>, total_size: i64) -> Option<Value> {
    if total_size <= 0 {
        return None;
    }
    let Some(header) = range_header else {
        return Some(json!({"start": 0, "end": total_size - 1, "partial": false}));
    };
    let re = Regex::new(r"(?i)^bytes=(\d*)-(\d*)$").unwrap();
    let Some(caps) = re.captures(header.trim()) else {
        return Some(json!({"invalid": true}));
    };
    let raw_start = &caps[1];
    let raw_end = &caps[2];
    if raw_start.is_empty() && raw_end.is_empty() {
        return Some(json!({"invalid": true}));
    }
    let (start, end) = if raw_start.is_empty() {
        let Ok(suffix) = raw_end.parse::<i64>() else {
            return Some(json!({"invalid": true}));
        };
        if suffix <= 0 {
            return Some(json!({"invalid": true}));
        }
        ((total_size - suffix).max(0), total_size - 1)
    } else {
        let Ok(start) = raw_start.parse::<i64>() else {
            return Some(json!({"invalid": true}));
        };
        let end = if raw_end.is_empty() {
            total_size - 1
        } else {
            let Ok(raw) = raw_end.parse::<i64>() else {
                return Some(json!({"invalid": true}));
            };
            raw.min(total_size - 1)
        };
        (start, end)
    };
    if start < 0 || start >= total_size || end < start {
        return Some(json!({"invalid": true}));
    }
    Some(json!({"start": start, "end": end, "partial": true}))
}

#[derive(Clone)]
pub struct RangeResponse {
    pub status: u16,
    pub url: String,
    pub content_range: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

impl RangeResponse {
    pub fn ok206(url: &str, start: usize, end: usize, total: usize, data: Vec<u8>) -> Self {
        Self {
            status: 206,
            url: url.to_string(),
            content_range: format!("bytes {start}-{end}/{total}"),
            content_type: "video/mp4".into(),
            data,
        }
    }
}

#[derive(Clone)]
struct CacheBlock {
    stream_key: String,
    buffer: Vec<u8>,
    size: usize,
}

#[derive(Clone)]
pub struct StreamMeta {
    pub total_size: usize,
    pub content_type: String,
    pub accept_ranges: bool,
    pub at: u64,
}

#[derive(Clone)]
struct LineStat {
    host: String,
    ok: u64,
    fail: u64,
    avg_ms: f64,
    last_ms: f64,
    last_at: u64,
}

pub struct MediaStreamCache {
    block_size: usize,
    max_bytes: usize,
    max_concurrency: usize,
    warm_blocks: usize,
    race_timeout_ms: u64,
    blocks: HashMap<String, CacheBlock>,
    lru: VecDeque<String>,
    meta_cache: HashMap<String, StreamMeta>,
    line_stats: HashMap<String, LineStat>,
    total_bytes: usize,
    hits: u64,
    misses: u64,
    now_ms: u64,
}

impl MediaStreamCache {
    pub fn new(
        block_size: Option<usize>,
        max_bytes: Option<usize>,
        max_concurrency: Option<usize>,
        warm_blocks: Option<usize>,
        race_timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Self {
        let safe_block_size = block_size.unwrap_or(DEFAULT_BLOCK_SIZE).max(16 * 1024);
        let safe_max_bytes = max_bytes
            .unwrap_or(DEFAULT_MAX_BYTES)
            .max(safe_block_size * 2);
        let safe_concurrency = max_concurrency.unwrap_or(DEFAULT_CONCURRENCY).clamp(1, 4);
        Self {
            block_size: safe_block_size,
            max_bytes: safe_max_bytes,
            max_concurrency: safe_concurrency,
            warm_blocks: warm_blocks.unwrap_or(DEFAULT_WARM_BLOCKS),
            race_timeout_ms: race_timeout_ms.unwrap_or(DEFAULT_RACE_TIMEOUT_MS),
            blocks: HashMap::new(),
            lru: VecDeque::new(),
            meta_cache: HashMap::new(),
            line_stats: HashMap::new(),
            total_bytes: 0,
            hits: 0,
            misses: 0,
            now_ms,
        }
    }

    pub fn default_cache() -> Self {
        Self::new(None, None, None, None, None, 0)
    }

    fn block_key(stream_key: &str, index: usize) -> String {
        format!("{stream_key}:{index}")
    }

    fn record_line_stat(&mut self, url: &str, ok: bool, elapsed_ms: f64) {
        let host = Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.to_string()))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "unknown".into());
        let now = self.now_ms;
        let entry = self
            .line_stats
            .entry(host.clone())
            .or_insert_with(|| LineStat {
                host,
                ok: 0,
                fail: 0,
                avg_ms: 0.0,
                last_ms: 0.0,
                last_at: 0,
            });
        if ok {
            entry.ok += 1;
            entry.avg_ms = if entry.ok == 1 {
                elapsed_ms
            } else {
                (entry.avg_ms * 0.7 + elapsed_ms * 0.3 + 0.5).floor()
            };
            entry.last_ms = elapsed_ms;
        } else {
            entry.fail += 1;
        }
        entry.last_at = now;
    }

    fn evict_if_needed(&mut self) {
        while self.total_bytes > self.max_bytes && !self.blocks.is_empty() {
            let Some(oldest) = self.lru.pop_front() else {
                break;
            };
            if let Some(entry) = self.blocks.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.size);
            }
        }
    }

    fn put_block(&mut self, stream_key: &str, index: usize, buffer: Vec<u8>) {
        if buffer.is_empty() {
            return;
        }
        let key = Self::block_key(stream_key, index);
        if let Some(prev) = self.blocks.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.size);
            if let Some(pos) = self.lru.iter().position(|k| k == &key) {
                self.lru.remove(pos);
            }
        }
        let size = buffer.len();
        self.blocks.insert(
            key.clone(),
            CacheBlock {
                stream_key: stream_key.to_string(),
                buffer,
                size,
            },
        );
        self.lru.push_back(key);
        self.total_bytes += size;
        self.evict_if_needed();
    }

    fn get_block(&mut self, stream_key: &str, index: usize) -> Option<Vec<u8>> {
        let key = Self::block_key(stream_key, index);
        let buffer = self.blocks.get(&key)?.buffer.clone();
        if let Some(pos) = self.lru.iter().position(|k| k == &key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key);
        self.hits += 1;
        Some(buffer)
    }

    pub fn probe<F>(&mut self, stream_key: &str, mut fetch_range: F) -> Option<StreamMeta>
    where
        F: FnMut(usize, usize) -> Option<RangeResponse>,
    {
        if let Some(cached) = self.meta_cache.get(stream_key) {
            if self.now_ms.saturating_sub(cached.at) < 10 * 60 * 1000 {
                return Some(cached.clone());
            }
        }
        let started_at = self.now_ms;
        let first_end = self.block_size - 1;
        let res = fetch_range(0, first_end)?;
        if res.status != 206 {
            return None;
        }
        let parsed = parse_content_range(&res.content_range)?;
        let total = parsed["total"].as_u64()? as usize;
        let parsed_start = parsed["start"].as_u64()? as usize;
        let parsed_end = parsed["end"].as_u64()? as usize;
        if total == 0 || parsed_start != 0 {
            return None;
        }
        let expected_len = parsed_end - parsed_start + 1;
        if res.data.len() > expected_len + 64 * 1024 {
            return None;
        }
        if res.data.len() == expected_len && expected_len <= self.block_size {
            self.put_block(stream_key, 0, res.data);
        }
        if !res.url.is_empty() {
            let elapsed = (self.now_ms.saturating_sub(started_at)).max(1) as f64;
            self.record_line_stat(&res.url, true, elapsed);
        }
        let meta = StreamMeta {
            total_size: total,
            content_type: if res.content_type.is_empty() {
                "video/mp4".into()
            } else {
                res.content_type
            },
            accept_ranges: true,
            at: self.now_ms,
        };
        self.meta_cache.insert(stream_key.to_string(), meta.clone());
        Some(meta)
    }

    pub fn fetch_block<F>(
        &mut self,
        stream_key: &str,
        index: usize,
        total_size: usize,
        mut fetch_range: F,
    ) -> Result<Vec<u8>, String>
    where
        F: FnMut(usize, usize) -> Option<RangeResponse>,
    {
        if let Some(cached) = self.get_block(stream_key, index) {
            return Ok(cached);
        }
        self.misses += 1;
        let start = index * self.block_size;
        let end = (start + self.block_size - 1).min(total_size.saturating_sub(1));
        let expected_len = end.saturating_sub(start) + 1;
        let started_at = self.now_ms;
        let res =
            fetch_range(start, end).ok_or_else(|| "分块请求未返回 206 (unknown)".to_string())?;
        if res.status != 206 {
            return Err(format!("分块请求未返回 206 ({})", res.status));
        }
        if res.data.len() > expected_len + 64 * 1024 {
            return Err("分块响应超过预期大小".into());
        }
        if res.data.len() != expected_len {
            return Err(format!(
                "分块长度不匹配 ({}/{})",
                res.data.len(),
                expected_len
            ));
        }
        self.put_block(stream_key, index, res.data.clone());
        if !res.url.is_empty() {
            let elapsed = (self.now_ms.saturating_sub(started_at)).max(1) as f64;
            self.record_line_stat(&res.url, true, elapsed);
        }
        Ok(res.data)
    }

    pub fn read_range<F>(
        &mut self,
        stream_key: &str,
        total_size: usize,
        start: usize,
        end: usize,
        mut fetch_range: F,
    ) -> Result<Vec<u8>, String>
    where
        F: FnMut(usize, usize) -> Option<RangeResponse>,
    {
        if total_size == 0 || start > end || end >= total_size {
            return Err("Range 无效".into());
        }
        let first_block = start / self.block_size;
        let last_block = end / self.block_size;
        let mut out = Vec::with_capacity(end - start + 1);
        for idx in first_block..=last_block {
            let block = self.fetch_block(stream_key, idx, total_size, &mut fetch_range)?;
            let block_start = idx * self.block_size;
            let slice_start = start.saturating_sub(block_start);
            let slice_end = (end - block_start + 1).min(block.len());
            if slice_start < slice_end {
                out.extend_from_slice(&block[slice_start..slice_end]);
            }
        }
        Ok(out)
    }

    /// Fetches missing blocks with at most `max_concurrency` simultaneous
    /// injected fetch requests, while reusing cached blocks and aborting on the
    /// supplied cancellation signal. Mirrors `createRangeStream`'s prefetch pool.
    pub fn read_range_concurrent<F>(
        &mut self,
        stream_key: &str,
        total_size: usize,
        start: usize,
        end: usize,
        fetch_range: F,
        signal: Option<&AbortSignal>,
    ) -> Result<Vec<u8>, String>
    where
        F: Fn(usize, usize) -> Option<RangeResponse> + Sync,
    {
        if total_size == 0 || start > end || end >= total_size {
            return Err("Range 无效".into());
        }
        if signal.map(AbortSignal::is_aborted).unwrap_or(false) {
            return Err("媒体读取已取消".into());
        }
        let first_block = start / self.block_size;
        let last_block = end / self.block_size;
        let mut blocks_map: HashMap<usize, Vec<u8>> = HashMap::new();
        let mut missing: Vec<usize> = Vec::new();
        for idx in first_block..=last_block {
            if let Some(cached) = self.get_block(stream_key, idx) {
                blocks_map.insert(idx, cached);
            } else {
                missing.push(idx);
            }
        }
        self.misses += missing.len() as u64;
        for window in missing.chunks(self.max_concurrency.max(1)) {
            if signal.map(AbortSignal::is_aborted).unwrap_or(false) {
                return Err("媒体读取已取消".into());
            }
            let block_size = self.block_size;
            let started_at = self.now_ms;
            let fetcher = &fetch_range;
            let results: Vec<(usize, usize, usize, Option<RangeResponse>)> =
                thread::scope(|scope| {
                    let handles: Vec<_> = window
                        .iter()
                        .map(|&idx| {
                            scope.spawn(move || {
                                let block_start = idx * block_size;
                                let block_end = (block_start + block_size - 1)
                                    .min(total_size.saturating_sub(1));
                                let response = fetcher(block_start, block_end);
                                (idx, block_start, block_end, response)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .filter_map(|handle| handle.join().ok())
                        .collect()
                });
            if signal.map(AbortSignal::is_aborted).unwrap_or(false) {
                return Err("媒体读取已取消".into());
            }
            let mut first_error: Option<String> = None;
            for (idx, block_start, block_end, response) in results {
                let expected_len = block_end.saturating_sub(block_start) + 1;
                let outcome = match response {
                    None => Err("分块请求未返回 206 (unknown)".to_string()),
                    Some(res) if res.status != 206 => {
                        Err(format!("分块请求未返回 206 ({})", res.status))
                    }
                    Some(res) if res.data.len() > expected_len + 64 * 1024 => {
                        Err("分块响应超过预期大小".into())
                    }
                    Some(res) if res.data.len() != expected_len => Err(format!(
                        "分块长度不匹配 ({}/{})",
                        res.data.len(),
                        expected_len
                    )),
                    Some(res) => Ok((idx, res)),
                };
                match outcome {
                    Ok((idx, res)) => {
                        let elapsed = (self.now_ms.saturating_sub(started_at)).max(1) as f64;
                        if !res.url.is_empty() {
                            self.record_line_stat(&res.url, true, elapsed);
                        }
                        self.put_block(stream_key, idx, res.data.clone());
                        blocks_map.insert(idx, res.data);
                    }
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        let mut out = Vec::with_capacity(end - start + 1);
        for idx in first_block..=last_block {
            let Some(block) = blocks_map.get(&idx) else {
                return Err("分块缺失".into());
            };
            let block_start = idx * self.block_size;
            let slice_start = start.saturating_sub(block_start);
            let slice_end = (end - block_start + 1).min(block.len());
            if slice_start < slice_end {
                out.extend_from_slice(&block[slice_start..slice_end]);
            }
        }
        Ok(out)
    }

    pub fn warm_ahead<F>(
        &mut self,
        stream_key: &str,
        start_byte: usize,
        block_count: Option<usize>,
        mut fetch_range: F,
    ) -> Value
    where
        F: FnMut(usize, usize) -> Option<RangeResponse>,
    {
        let Some(meta) = self.probe(stream_key, &mut fetch_range) else {
            return json!({"warmed": 0, "totalSize": 0});
        };
        let count = block_count.unwrap_or(self.warm_blocks).max(1);
        let start_block = start_byte / self.block_size;
        let max_block = (meta.total_size - 1) / self.block_size;
        let end_block = max_block.min(start_block + count - 1);
        let mut warmed = 0;
        for idx in start_block..=end_block {
            if self
                .fetch_block(stream_key, idx, meta.total_size, &mut fetch_range)
                .is_ok()
            {
                warmed += 1;
            }
        }
        json!({"warmed": warmed, "totalSize": meta.total_size})
    }

    /// Races up to `max(2, max_parallel)` candidate probes concurrently, returns
    /// the first healthy line, aborts slower losers, and records per-host stats.
    pub fn race_candidates<F>(
        &mut self,
        candidates: &[Value],
        probe_candidate: F,
    ) -> Result<Value, String>
    where
        F: Fn(&Value, Option<&AbortSignal>) -> Result<Value, String> + Send + Sync + 'static,
    {
        self.race_candidates_with(candidates, probe_candidate, 3, self.race_timeout_ms, None)
    }

    pub fn race_candidates_with<F>(
        &mut self,
        candidates: &[Value],
        probe_candidate: F,
        max_parallel: usize,
        timeout_ms: u64,
        signal: Option<&AbortSignal>,
    ) -> Result<Value, String>
    where
        F: Fn(&Value, Option<&AbortSignal>) -> Result<Value, String> + Send + Sync + 'static,
    {
        let list: Vec<&Value> = candidates
            .iter()
            .filter(|c| {
                c.get("url")
                    .and_then(Value::as_str)
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
            })
            .collect();
        if list.is_empty() {
            return Err("没有可用的播放线路".into());
        }
        if list.len() == 1 {
            let started = Instant::now();
            let result = probe_candidate(list[0], signal)?;
            let elapsed = started.elapsed().as_millis().max(1) as u64;
            let url = list[0].get("url").and_then(Value::as_str).unwrap_or("");
            self.record_line_stat(url, true, elapsed as f64);
            return Ok(json!({"candidate": list[0], "result": result, "elapsedMs": elapsed}));
        }
        let pool_len = list.len().min(max_parallel.max(2));
        let pool: Vec<Value> = list
            .iter()
            .take(pool_len)
            .map(|value| (*value).clone())
            .collect();
        let controllers: Vec<AbortSignal> = (0..pool_len).map(|_| AbortSignal::new()).collect();
        if let Some(parent) = signal {
            if parent.is_aborted() {
                for controller in &controllers {
                    controller.abort();
                }
                return Err("线路竞速已取消".into());
            }
        }
        let abort_all_except = |except: Option<usize>| {
            for (idx, controller) in controllers.iter().enumerate() {
                if Some(idx) != except {
                    controller.abort();
                }
            }
        };
        let probe = Arc::new(probe_candidate);
        let (tx, rx) = mpsc::channel::<(usize, Result<Value, String>, bool, u64)>();
        for (idx, candidate) in pool.iter().cloned().enumerate() {
            let probe = probe.clone();
            let controller = controllers[idx].clone();
            let sender = tx.clone();
            let started = Instant::now();
            thread::spawn(move || {
                let result = probe(&candidate, Some(&controller));
                let elapsed = started.elapsed().as_millis().max(1) as u64;
                let aborted = controller.is_aborted();
                let _ = sender.send((idx, result, aborted, elapsed));
            });
        }
        drop(tx);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(500));
        let mut received = 0usize;
        let mut failures = 0usize;
        let mut last_error: Option<String> = None;
        let mut winner: Option<(usize, Value, u64)> = None;
        let mut terminal_error: Option<String> = None;
        while received < pool_len && winner.is_none() && terminal_error.is_none() {
            if let Some(parent) = signal {
                if parent.is_aborted() {
                    abort_all_except(None);
                    terminal_error = Some("线路竞速已取消".into());
                    break;
                }
            }
            let now = Instant::now();
            if now >= deadline {
                abort_all_except(None);
                terminal_error = Some("线路竞速超时".into());
                break;
            }
            let wait = (deadline - now).min(Duration::from_millis(50));
            match rx.recv_timeout(wait) {
                Ok((idx, result, aborted, elapsed)) => {
                    received += 1;
                    let url = pool[idx].get("url").and_then(Value::as_str).unwrap_or("");
                    match result {
                        Ok(value) => {
                            abort_all_except(Some(idx));
                            self.record_line_stat(url, true, elapsed as f64);
                            winner = Some((idx, value, elapsed));
                        }
                        Err(error) => {
                            if !aborted {
                                self.record_line_stat(url, false, elapsed as f64);
                            }
                            failures += 1;
                            last_error = Some(error);
                            if failures >= pool_len {
                                terminal_error = Some(
                                    last_error
                                        .clone()
                                        .unwrap_or_else(|| "所有线路竞速失败".into()),
                                );
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some((idx, result, elapsed)) = winner {
            return Ok(json!({"candidate": pool[idx], "result": result, "elapsedMs": elapsed}));
        }
        if let Some(error) = terminal_error {
            return Err(error);
        }
        abort_all_except(None);
        Err(last_error.unwrap_or_else(|| "所有线路竞速失败".into()))
    }

    pub fn invalidate(&mut self, stream_key: &str) {
        self.meta_cache.remove(stream_key);
        let keys: Vec<String> = self
            .blocks
            .iter()
            .filter(|(_, block)| block.stream_key == stream_key)
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            if let Some(entry) = self.blocks.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.size);
            }
            if let Some(pos) = self.lru.iter().position(|k| k == &key) {
                self.lru.remove(pos);
            }
        }
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
        self.lru.clear();
        self.meta_cache.clear();
        self.total_bytes = 0;
    }

    pub fn get_stats(&self) -> Value {
        let mut lines: Vec<&LineStat> = self.line_stats.values().collect();
        lines.sort_by(|a, b| {
            let av = if a.avg_ms == 0.0 { 99999.0 } else { a.avg_ms };
            let bv = if b.avg_ms == 0.0 { 99999.0 } else { b.avg_ms };
            av.partial_cmp(&bv).unwrap_or(std::cmp::Ordering::Equal)
        });
        let lines_json: Vec<Value> = lines
            .into_iter()
            .map(|l| json!({"host": l.host, "ok": l.ok, "fail": l.fail, "avgMs": l.avg_ms, "lastMs": l.last_ms, "lastAt": l.last_at}))
            .collect();
        json!({
            "blockSize": self.block_size,
            "maxBytes": self.max_bytes,
            "cachedBytes": self.total_bytes,
            "cachedBlocks": self.blocks.len(),
            "inflightBlocks": 0,
            "hits": self.hits,
            "misses": self.misses,
            "lines": lines_json,
        })
    }

    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    pub fn race_timeout_ms(&self) -> u64 {
        self.race_timeout_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn payload(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    fn fetcher<'a>(
        payload: Vec<u8>,
        url: &'static str,
        calls: &'a mut dyn FnMut(),
    ) -> impl FnMut(usize, usize) -> Option<RangeResponse> + 'a {
        move |start, end| {
            calls();
            let slice_end = (end + 1).min(payload.len());
            let slice = payload[start..slice_end].to_vec();
            let len = slice.len();
            Some(RangeResponse::ok206(
                url,
                start,
                start + len - 1,
                payload.len(),
                slice,
            ))
        }
    }

    #[test]
    fn parses_content_range_and_byte_range() {
        assert_eq!(
            parse_content_range("bytes 0-1023/4096"),
            Some(json!({"start": 0, "end": 1023, "total": 4096}))
        );
        assert_eq!(parse_content_range("invalid"), None);
        assert_eq!(parse_content_range("bytes 0-4096/4096"), None);
        assert_eq!(
            parse_byte_range(Some("bytes=100-199"), 1000),
            Some(json!({"start": 100, "end": 199, "partial": true}))
        );
        assert_eq!(
            parse_byte_range(Some("bytes=-100"), 1000),
            Some(json!({"start": 900, "end": 999, "partial": true}))
        );
        assert_eq!(
            parse_byte_range(Some("bytes=1500-"), 1000),
            Some(json!({"invalid": true}))
        );
        assert_eq!(
            parse_byte_range(None, 1000),
            Some(json!({"start": 0, "end": 999, "partial": false}))
        );
        assert_eq!(parse_byte_range(Some("bytes=0-10"), 0), None);
    }

    #[test]
    fn block_cache_serves_concurrent_ranges_and_reuses_blocks() {
        let data = payload(128 * 1024);
        let mut fetch_count = 0usize;
        let mut cache =
            MediaStreamCache::new(Some(32 * 1024), Some(256 * 1024), Some(2), None, None, 1000);
        let meta = {
            let mut calls = || fetch_count += 1;
            cache
                .probe(
                    "ep1",
                    fetcher(
                        data.clone(),
                        "https://cdn-a.example.com/video.mp4",
                        &mut calls,
                    ),
                )
                .unwrap()
        };
        assert_eq!(meta.total_size, data.len());
        assert_eq!(fetch_count, 1);
        let full = {
            let mut calls = || fetch_count += 1;
            cache
                .read_range(
                    "ep1",
                    data.len(),
                    0,
                    data.len() - 1,
                    fetcher(
                        data.clone(),
                        "https://cdn-a.example.com/video.mp4",
                        &mut calls,
                    ),
                )
                .unwrap()
        };
        assert_eq!(full, data);
        assert_eq!(fetch_count, 4);
        let sub = {
            let mut calls = || fetch_count += 1;
            cache
                .read_range(
                    "ep1",
                    data.len(),
                    10000,
                    70000,
                    fetcher(
                        data.clone(),
                        "https://cdn-a.example.com/video.mp4",
                        &mut calls,
                    ),
                )
                .unwrap()
        };
        assert_eq!(sub, data[10000..=70000]);
        assert_eq!(fetch_count, 4);
        assert!(cache.get_stats()["hits"].as_u64().unwrap() >= 3);
    }

    #[test]
    fn lru_eviction_respects_max_bytes() {
        let data = payload(128 * 1024);
        let mut cache =
            MediaStreamCache::new(Some(32 * 1024), Some(64 * 1024), None, None, None, 1000);
        let mut calls = || {};
        let warmed = cache.warm_ahead(
            "ep2",
            0,
            Some(4),
            fetcher(data, "https://cdn.example.com/v.mp4", &mut calls),
        );
        assert_eq!(warmed["warmed"], 4);
        assert!(cache.get_stats()["cachedBytes"].as_u64().unwrap() <= 64 * 1024);
        assert_eq!(cache.get_stats()["cachedBlocks"], 2);
    }

    #[test]
    fn race_candidates_records_line_stats() {
        let mut cache = MediaStreamCache::new(None, None, None, None, Some(2000), 1000);
        let candidates = vec![
            json!({"url": "https://fast.example.com/v.mp4"}),
            json!({"url": "https://slow.example.com/v.mp4"}),
        ];
        let winner = cache
            .race_candidates(&candidates, |cand, _signal| {
                if cand["url"].as_str().unwrap().contains("fast") {
                    Ok(json!({"ok": true}))
                } else {
                    Err("slow".into())
                }
            })
            .unwrap();
        assert_eq!(winner["candidate"]["url"], "https://fast.example.com/v.mp4");
        let stats = cache.get_stats();
        assert!(stats["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["host"] == "fast.example.com" && l["ok"] == 1));
    }

    #[test]
    fn concurrent_range_fetch_prefetches_up_to_configured_concurrency() {
        let data = payload(128 * 1024);
        let mut cache =
            MediaStreamCache::new(Some(32 * 1024), Some(256 * 1024), Some(2), None, None, 1000);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let active_fetch = active.clone();
        let peak_fetch = peak.clone();
        let data_fetch = data.clone();
        let fetch = move |start: usize, end: usize| {
            let now = active_fetch.fetch_add(1, Ordering::SeqCst) + 1;
            let mut old = peak_fetch.load(Ordering::SeqCst);
            while now > old {
                match peak_fetch.compare_exchange(old, now, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(value) => old = value,
                }
            }
            thread::sleep(Duration::from_millis(20));
            actives_dec(&active_fetch);
            let slice_end = (end + 1).min(data_fetch.len());
            Some(RangeResponse::ok206(
                "https://cdn-a.example.com/video.mp4",
                start,
                start + (slice_end - start) - 1,
                data_fetch.len(),
                data_fetch[start..slice_end].to_vec(),
            ))
        };
        let full = cache
            .read_range_concurrent("ep1", data.len(), 0, data.len() - 1, fetch, None)
            .unwrap();
        assert_eq!(full, data);
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(cache.get_stats()["cachedBlocks"], 4);
        let hit = cache
            .read_range_concurrent("ep1", data.len(), 1000, 70000, |_, _| None, None)
            .unwrap();
        assert_eq!(hit, data[1000..=70000]);
        assert!(cache.get_stats()["hits"].as_u64().unwrap() >= 3);
        let aborted = AbortSignal::new();
        aborted.abort();
        assert!(cache
            .read_range_concurrent(
                "ep1",
                data.len(),
                0,
                data.len() - 1,
                |_, _| None,
                Some(&aborted)
            )
            .is_err());
    }

    fn actives_dec(value: &AtomicUsize) {
        value.fetch_sub(1, Ordering::SeqCst);
    }

    #[test]
    fn race_candidates_runs_parallel_and_aborts_slower_losers() {
        use std::sync::atomic::AtomicBool;
        let mut cache = MediaStreamCache::new(None, None, None, None, Some(2000), 1000);
        let candidates = vec![
            json!({"url": "https://slow.example.com/v.mp4", "label": "slow"}),
            json!({"url": "https://fast.example.com/v.mp4", "label": "fast"}),
        ];
        let slow_aborted = Arc::new(AtomicBool::new(false));
        let slow_aborted_flag = slow_aborted.clone();
        let winner = cache
            .race_candidates_with(
                &candidates,
                move |cand, signal| {
                    if cand["label"] == "fast" {
                        thread::sleep(Duration::from_millis(15));
                        Ok(json!({"ok": true, "label": "fast"}))
                    } else {
                        let aborted = signal
                            .map(|s| s.wait_aborted_timeout(Duration::from_millis(1000)))
                            .unwrap_or(false);
                        if aborted {
                            slow_aborted_flag.store(true, Ordering::SeqCst);
                            Err("aborted".into())
                        } else {
                            Ok(json!({"ok": true, "label": "slow"}))
                        }
                    }
                },
                3,
                2000,
                None,
            )
            .unwrap();
        assert_eq!(winner["candidate"]["label"], "fast");
        // allow loser thread to observe abort
        for _ in 0..50 {
            if slow_aborted.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(slow_aborted.load(Ordering::SeqCst));
        let stats = cache.get_stats();
        assert!(stats["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["host"] == "fast.example.com" && l["ok"] == 1));
        let cancelled = AbortSignal::new();
        cancelled.abort();
        let err = cache
            .race_candidates_with(&candidates, |_, _| Ok(json!({})), 3, 2000, Some(&cancelled))
            .unwrap_err();
        assert_eq!(err, "线路竞速已取消");
        let timeout = cache
            .race_candidates_with(
                &candidates,
                |_, signal| {
                    let aborted = signal
                        .map(|s| s.wait_aborted_timeout(Duration::from_millis(5000)))
                        .unwrap_or(true);
                    if aborted {
                        Err("aborted".into())
                    } else {
                        Ok(json!({}))
                    }
                },
                3,
                500,
                None,
            )
            .unwrap_err();
        assert_eq!(timeout, "线路竞速超时");
    }
}
