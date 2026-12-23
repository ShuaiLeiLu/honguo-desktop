# Rust rewrite benchmarks (2026-12-21)

Reproduce from repository root:

```bash
cd rust && cargo build --release --offline -p hg-bench -p hg-gui
cd .. && node rust/bench-system-compare.mjs
```

Legacy algorithm-only comparison still works:

```bash
cd rust && ./target/release/hg-bench 50000
node ../rust/bench-compare.mjs 50000
```

All measurements below were collected on Linux arm64 (`6.17.0-1014-nvidia`, Node `v22.23.1`, Rust release profile, 2026-12-21), taking the **median of 3 real local rounds**.

## 1. Core algorithm workloads (50,000 iterations)

| Workload | Original JS (ms) | Rust (ms) | Speedup (JS/Rust) |
|---|---:|---:|---:|
| Episode range parsing (21 values × 50k) | 52.349 | 9.781 | **5.35×** |
| Watch history list + sequel/similar grouping (500 passes × 200 rows) | 1,756.049 | 652.728 | **2.69×** |
| Search normalization/ranking/dedupe (2.5k passes × 500 rows) | 514.270 | 393.761 | **1.31×** |
| Danmaku comment header signing (X-Gorgon/X-Ladon/X-Argus, 5k calls) | 463.459 | 33.805 | **13.71×** |

Checksums matched identically on both sides: `{"acc":2100000,"history_rows":100000,"ranked":1250000,"signed":30000}`.

## 2. Parallel multi-chunk HTTP Range download (24 MiB loopback, 3×2 MiB chunks)

| Implementation | Median elapsed (ms) | Median throughput (MB/s) | Speedup |
|---|---:|---:|---:|
| Original JS (`src/native/parallel-download.js`) | 31.18 | 769.65 | 1.00× |
| Rust (`hg_download::parallel::download_media_to_file` + `request_media_http`) | 14.77 | 1,624.73 | **2.11×** |

All 6 downloaded files matched the exact server SHA-256 (`1aa7c92585d861ca89bcd5fe2361f7bad570979761eae883d57b2d8c87b0e2ec`) at `25,165,824` bytes with 13 Range requests per run on both sides.

## 3. SQLite store (500 progress upserts + 200 download rows + 500 point reads)

| Implementation | Open (ms) | Write (ms) | Read (ms) | Close (ms) | Total (ms) | Ratio |
|---|---:|---:|---:|---:|---:|---:|
| Original JS (`src/native/sqlite-store.js`, `node:sqlite`) | 2.86 | 8.38 | 3.16 | 2.16 | 16.32 | 1.00× |
| Rust (`hg-core::sqlite_store`, `rusqlite` bundled SQLite) | 3.76 | 12.70 | 3.88 | 2.28 | 21.90 | 0.74× |

## 4. Background-thread CPU frame enhancement (Rust, 640×360 RGBA input)

| Workload | Frames | Median elapsed (ms) | Median FPS | Output |
|---|---:|---:|---:|---|
| Sharpen (strength 50, reused scratch buffers) | 60 | 66.26 | **905.6 FPS** | 640×360 |
| Anime4K 2× + sharpen (strength 50) | 30 | 171.89 | **174.5 FPS** | 1280×720 |

Original JS runs sharpen/Anime4K on WebGPU shaders (`src/videoEnhancement.js` + `anime4k-webgpu`), which has no equivalent headless Node CPU baseline; no JS CPU number is fabricated.

## 5. Cold start & Peak RSS (measured via GNU `/usr/bin/time -v`)

| Runtime | Cold start median (s) | Peak RSS median (MB) | Notes |
|---|---:|---:|---|
| Rust `hg-gui` release (`HG_GUI_OFFLINE=1 HG_GUI_SMOKE_FRAMES=5`, `xvfb-run` + software GL) | **1.440 s** | **139.7 MB** | 完整原生桌面 GUI 启动至渲染 5 帧并退出（含约 0.3s 冒烟帧间隔；优化前因首帧同步离线超时与 19MB 字体为 24.46s / 243.7 MB） |
| Node backend core 9 modules (non-GUI baseline) | 0.030 s | 45.8 MB | 仅加载后端 JS 模块；本机未安装 Electron 二进制，不与 Electron Chromium 完整多进程数据混淆 |

## 6. Trilingual dynamic translation hot path (`hg-core::i18n`)

- 2,000 English dynamic translations: **22.4 ms** (~11.2 µs/call)
- 2,000 Traditional Chinese dynamic translations: **22.8 ms** (~11.4 µs/call)
- `hg-gui` full 51-test suite (including all 12 pages + 15 settings subpages headless rendering): **1.44 s**.
