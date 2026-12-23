use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|arg| arg == "--system") {
        let mode = args.get(pos + 1).map(String::as_str).unwrap_or("");
        if let Err(error) = run_system(mode, &args) {
            eprintln!("hg-bench --system {mode} failed: {error}");
            std::process::exit(1);
        }
        return;
    }

    let iterations: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(50_000);
    run_algorithms(iterations);
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|idx| args.get(idx + 1))
        .cloned()
}

fn run_algorithms(iterations: usize) {
    let start = Instant::now();
    let mut acc = 0usize;
    for _ in 0..iterations {
        acc += hg_gui::models::parse_episode_range("1-30, 45，50-60", 80)
            .unwrap()
            .len();
    }
    let episode_ms = start.elapsed().as_secs_f64() * 1000.0;

    let rows: Vec<Value> = (0..200)
        .map(|i| {
            json!({
                "series_id": format!("70000000000000{:05}", i + 10000),
                "series_title": format!("测试剧{:04}第{}季", i % 80, (i % 5) + 1),
                "cover": "//p3-novel.byteimg.com/novel-pic/a~tplv.image",
                "total": 60,
            })
        })
        .collect();
    let playback: Value = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let sid = r["series_id"].as_str().unwrap().to_string();
            (
                sid,
                json!({"watched": true, "vid_index": (i % 10 + 1) as i64, "currentTime": 12.5, "updatedAt": (i as f64) * 10.0, "knownTotal": 60, "unreadEpisodes": (i % 3) as i64}),
            )
        })
        .collect::<serde_json::Map<String, Value>>()
        .into_iter()
        .collect();

    // Keep inputs outside the timed loop; JS benchmark uses the identical data shape.
    let start = Instant::now();
    let mut history_rows = 0usize;
    for _ in 0..(iterations / 100).max(1) {
        history_rows += hg_core::watch_history::list_history(&rows, &playback, true).len();
    }
    let history_ms = start.elapsed().as_secs_f64() * 1000.0;

    let search_items: Vec<Value> = (0..500)
        .map(|i| {
            json!({
                "series_id": format!("70000000000000{:05}", i + 20000),
                "series_title": format!("都市重生反击{:04}", i % 97),
                "score": ((i * 7919) % 1000) as f64 / 10.0,
                "heat": ((i * 104729) % 100000) as f64,
            })
        })
        .collect();
    let search_value = Value::Array(search_items);
    let start = Instant::now();
    let mut ranked = 0usize;
    for iter in 0..(iterations / 20).max(1) {
        ranked += hg_sources::models::rank_search_results(
            Some(&search_value),
            &format!("都市 重生 {}", iter % 10),
        )
        .len();
    }
    let search_ms = start.elapsed().as_secs_f64() * 1000.0;

    let sign_loops = (iterations / 10).max(1);
    let start = Instant::now();
    let mut signed = 0usize;
    for i in 0..sign_loops {
        let stamp = 1700000000000i64 + i as i64;
        let nonce = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        signed += hg_sources::sign::sign_comment_headers(
            "aid=8662&group_id=7412345678901234999&group_type=30&data_type=4&commit_source=3&text=benchmark",
            stamp,
            &nonce,
            "8662",
        )
        .len();
    }
    let sign_ms = start.elapsed().as_secs_f64() * 1000.0;
    println!("iterations={iterations} episode_ms={episode_ms:.3} history_ms={history_ms:.3} search_ms={search_ms:.3} sign_ms={sign_ms:.3} checks={acc},{history_rows},{ranked},{signed}");
}

fn run_system(mode: &str, args: &[String]) -> Result<(), String> {
    match mode {
        "sqlite" | "sqlite-store" | "sqlite_store" => bench_sqlite(),
        "parallel-download" | "parallel_download" => bench_parallel_download(args),
        "frame-enhance" | "frame_enhance" => bench_frame_enhance(),
        other => Err(format!(
            "unknown --system mode '{other}' (expected sqlite_store, parallel_download or frame_enhance)"
        )),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("hg-bench-{}-{}-{}", tag, std::process::id(), nanos));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn emit_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string())
    );
}

fn bench_sqlite() -> Result<(), String> {
    use hg_core::sqlite_store::SqliteStore;

    let dir = temp_dir("sqlite");
    let outcome = (|| -> Result<Value, String> {
        let progress_records: Vec<(String, Value, bool)> = (0..500usize)
            .map(|i| {
                let sid = format!("70000000000000{:05}", i + 10000);
                let data = json!({
                    "vid": format!("v{:05}", i),
                    "vid_index": (i % 60) + 1,
                    "position": (((i * 137) % 36000) as f64) / 10.0,
                    "duration": 120.0,
                    "updatedAt": 1700000000000i64 + (i as i64) * 1000,
                    "title": format!("基准测试剧{:04}", i % 80),
                });
                (sid, data, i % 3 == 0)
            })
            .collect();

        let tasks: Vec<Value> = (0..200usize)
            .map(|i| {
                let status = match i % 4 {
                    0 => "completed",
                    1 => "downloading",
                    2 => "pending",
                    _ => "failed",
                };
                json!({
                    "id": format!("task-{:04}", i),
                    "title": format!("基准测试剧{:04}第{}季", i % 80, (i % 5) + 1),
                    "filename": format!("task-{:04}.mp4", i),
                    "savePath": format!("/tmp/hg-bench/task-{:04}.mp4", i),
                    "status": status,
                    "hasDanmaku": i % 2 == 0,
                    "hasComments": i % 5 == 0,
                    "hongguoInfo": {
                        "series_id": format!("70000000000000{:05}", (i % 500) + 10000),
                        "vid": format!("v{:05}", i % 500),
                        "vid_index": (i % 60) + 1,
                    }
                })
            })
            .collect();

        let open_started = Instant::now();
        let mut store = SqliteStore::open(&dir, None).map_err(|e| e.to_string())?;
        let open_ms = open_started.elapsed().as_secs_f64() * 1000.0;

        let write_started = Instant::now();
        for (sid, data, synced) in &progress_records {
            store.save_progress(sid, data, *synced);
        }
        store
            .sync_downloads_snapshot(&tasks)
            .map_err(|e| e.to_string())?;
        let write_ms = write_started.elapsed().as_secs_f64() * 1000.0;

        let read_started = Instant::now();
        let listed = store.list_progress(500);
        let mut point_reads = 0usize;
        for (sid, _, _) in &progress_records {
            if store.get_progress(sid).is_some() {
                point_reads += 1;
            }
        }
        let read_ms = read_started.elapsed().as_secs_f64() * 1000.0;

        let close_started = Instant::now();
        store.close();
        let close_ms = close_started.elapsed().as_secs_f64() * 1000.0;

        if listed.len() != 500 || point_reads != 500 {
            return Err(format!(
                "sqlite read verification failed: list={} point_reads={}",
                listed.len(),
                point_reads
            ));
        }

        Ok(json!({
            "mode": "sqlite_store",
            "progress_records": 500,
            "download_records": 200,
            "open_ms": open_ms,
            "write_ms": write_ms,
            "read_ms": read_ms,
            "close_ms": close_ms,
            "total_ms": open_ms + write_ms + read_ms + close_ms,
            "checks": {
                "progress_rows": listed.len(),
                "point_reads": point_reads,
                "download_tasks_written": tasks.len(),
            }
        }))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let value = outcome?;
    emit_json(&value);
    Ok(())
}

fn bench_parallel_download(args: &[String]) -> Result<(), String> {
    use hg_download::parallel::{
        download_media_to_file, request_media_http, CdnLinePicker, DownloadError, DownloadOptions,
        MediaChunk, MediaHttpConfig, Semaphore, DEFAULT_GLOBAL_MAX_CHUNKS,
    };
    use hg_net::http::ProxyMode;

    let url =
        flag_value(args, "--url").ok_or_else(|| "parallel_download requires --url".to_string())?;
    let out =
        flag_value(args, "--out").ok_or_else(|| "parallel_download requires --out".to_string())?;
    let play_info = json!({"url": url, "source": "app", "vid": "bench"});
    let options = DownloadOptions::default();
    let picker = Arc::new(CdnLinePicker::new());
    let semaphore = Semaphore::new(DEFAULT_GLOBAL_MAX_CHUNKS);
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_counter = Arc::clone(&requests);
    let http_config = MediaHttpConfig {
        proxy: ProxyMode::Direct,
        guard: false,
        trusted_official_dns: false,
    };

    let request_media =
        move |info: &Value, start: usize, end: usize| -> Result<MediaChunk, DownloadError> {
            requests_counter.fetch_add(1, Ordering::SeqCst);
            request_media_http(info, start, end, &http_config)
        };

    let started = Instant::now();
    let result = download_media_to_file(
        &play_info,
        &out,
        request_media,
        &options,
        picker,
        semaphore,
        None::<fn(u64, u64)>,
    )
    .map_err(|e| e.to_string())?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

    let file_len = std::fs::metadata(&out)
        .map(|m| m.len())
        .map_err(|e| format!("output file missing: {e}"))?;
    if file_len != result.total_bytes || result.received_bytes != result.total_bytes {
        return Err(format!(
            "download size mismatch: file={} received={} total={}",
            file_len, result.received_bytes, result.total_bytes
        ));
    }
    let mib = result.total_bytes as f64 / (1024.0 * 1024.0);
    let throughput_mb_s = if elapsed_ms > 0.0 {
        mib / (elapsed_ms / 1000.0)
    } else {
        0.0
    };
    emit_json(&json!({
        "mode": "parallel_download",
        "bytes": result.total_bytes,
        "received_bytes": result.received_bytes,
        "parallel": result.parallel,
        "requests": requests.load(Ordering::SeqCst),
        "elapsed_ms": elapsed_ms,
        "throughput_mb_s": throughput_mb_s,
        "out": out,
    }));
    Ok(())
}

fn bench_frame_enhance() -> Result<(), String> {
    use hg_gui::media::{enhance_buffers, EnhanceScratch};

    // These match the internal mode codes used by hg-gui's streaming player.
    const MODE_SHARPEN: u8 = 1;
    const MODE_ANIME4K: u8 = 2;
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 360;
    const STRENGTH: f32 = 50.0;
    const SHARPEN_FRAMES: usize = 60;
    const ANIME4K_FRAMES: usize = 30;

    let mut raw = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let idx = ((y * WIDTH + x) * 4) as usize;
            raw[idx] = ((x * 7 + y * 3) % 256) as u8;
            raw[idx + 1] = ((x * 5 + y * 11) % 256) as u8;
            raw[idx + 2] = ((x * 13 + y * 17) % 256) as u8;
            raw[idx + 3] = 255;
        }
    }

    let mut scratch = EnhanceScratch::new();
    let mut out: Vec<u8> = Vec::new();

    let sharpen_started = Instant::now();
    let mut sharpen_dims = (0u32, 0u32);
    for _ in 0..SHARPEN_FRAMES {
        sharpen_dims = enhance_buffers(
            &mut raw,
            WIDTH,
            HEIGHT,
            MODE_SHARPEN,
            STRENGTH,
            &mut scratch,
            &mut out,
        );
    }
    let sharpen_ms = sharpen_started.elapsed().as_secs_f64() * 1000.0;
    if sharpen_dims != (WIDTH, HEIGHT) || out.len() != (WIDTH as usize * HEIGHT as usize * 4) {
        return Err(format!(
            "sharpen output mismatch: dims={}x{} bytes={}",
            sharpen_dims.0,
            sharpen_dims.1,
            out.len()
        ));
    }

    let anime_started = Instant::now();
    let mut anime_dims = (0u32, 0u32);
    for _ in 0..ANIME4K_FRAMES {
        anime_dims = enhance_buffers(
            &mut raw,
            WIDTH,
            HEIGHT,
            MODE_ANIME4K,
            STRENGTH,
            &mut scratch,
            &mut out,
        );
    }
    let anime4k_ms = anime_started.elapsed().as_secs_f64() * 1000.0;
    if anime_dims != (WIDTH * 2, HEIGHT * 2)
        || out.len() != (WIDTH as usize * 2 * HEIGHT as usize * 2 * 4)
    {
        return Err(format!(
            "anime4k output mismatch: dims={}x{} bytes={}",
            anime_dims.0,
            anime_dims.1,
            out.len()
        ));
    }

    let sharpen_fps = if sharpen_ms > 0.0 {
        SHARPEN_FRAMES as f64 * 1000.0 / sharpen_ms
    } else {
        0.0
    };
    let anime4k_fps = if anime4k_ms > 0.0 {
        ANIME4K_FRAMES as f64 * 1000.0 / anime4k_ms
    } else {
        0.0
    };
    emit_json(&json!({
        "mode": "frame_enhance",
        "width": WIDTH,
        "height": HEIGHT,
        "sharpen_frames": SHARPEN_FRAMES,
        "sharpen_ms": sharpen_ms,
        "sharpen_fps": sharpen_fps,
        "sharpen_out": format!("{}x{}", sharpen_dims.0, sharpen_dims.1),
        "anime4k_frames": ANIME4K_FRAMES,
        "anime4k_ms": anime4k_ms,
        "anime4k_fps": anime4k_fps,
        "anime4k_out": format!("{}x{}", anime_dims.0, anime_dims.1),
        "total_ms": sharpen_ms + anime4k_ms,
    }));
    Ok(())
}
