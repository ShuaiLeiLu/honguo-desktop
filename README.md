<p align="center">
  <img src="build/icon.png" alt="Hongguo Drama Desktop Icon" width="112" height="112">
</p>

<h1 align="center">Hongguo Drama · Desktop (Rust Edition)</h1>

<p align="center">
  <strong>A pure-Rust cross-platform desktop client to discover, stream, sync, download, and merge short dramas.</strong>
</p>

<p align="center">
  Refactored from the original Electron + React edition into a native Rust workspace (<code>egui/eframe</code> + bundled SQLite).<br>
  Zero Node.js / Electron runtime dependencies · Full v10.2.7 feature parity · Automatic legacy data migration.
</p>

<p align="center">
  <a href="https://jaoktom.cv/"><img alt="Official Download Page (jaoktom.cv)" src="docs/assets/btn-download-site-en.svg" height="52"></a>
  &nbsp;&nbsp;
  <a href="https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest"><img alt="GitHub Release Assets" src="docs/assets/btn-download-github-en.svg" height="52"></a>
</p>

<p align="center">
  <a href="https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest"><img alt="Version 10.2.7" src="https://img.shields.io/badge/version-v10.2.7-c8383d?style=flat-square"></a>
  <img alt="Pure Rust" src="https://img.shields.io/badge/built_with-Rust_%2B_egui-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-macOS_arm64%2Fx64_%C2%B7_Win_x64_%C2%B7_Linux_x64-55746b?style=flat-square">
  <img alt="Workspace Tests" src="https://img.shields.io/badge/tests-755_passing-2f6f62?style=flat-square">
  <a href="LICENSE"><img alt="GPL-3.0 License" src="https://img.shields.io/badge/license-GPL--3.0-555555?style=flat-square"></a>
</p>

<p align="center">
  <strong>English</strong> · <a href="README_ZH.md">简体中文</a>
</p>

<p align="center">
  <a href="#origin--refactor-notice">Origin &amp; Attribution</a> ·
  <a href="#features">Features</a> ·
  <a href="#performance-benchmarks">Benchmarks</a> ·
  <a href="#workspace-architecture">Architecture</a> ·
  <a href="#download--install">Download</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="#license--credits">License</a>
</p>

---

## Origin & Refactor Notice

> [!NOTE]
> **Refactored from the Original Edition**
>
> This project is a **full pure-Rust rewrite refactored from the original Electron + React + Node.js edition of [`jackotom/hongguo-drama`](https://github.com/jackotom/hongguo-drama)** (synchronized through **v10.2.7**).
>
> - **100% Feature & Behavior Parity**: All 118 original desktop capabilities, multi-source protocols, account sync flows, and operational workflows are re-implemented in Rust under [`rust/`](rust/).
> - **Seamless Upgrade**: Existing Electron users keep their settings, SQLite database (`hongguo.db`), watch history, download tasks, and session files via automatic lossless one-time migration without touching the original files.
> - **Upstream Continuity**: Continues the original **[GPL-3.0](LICENSE)** license and preserves all upstream attributions, contributor credits, and reference source code in this repository. Detailed audit and mapping records live in [`docs/rust-rewrite/`](docs/rust-rewrite/).

---

## Features

| Area | Highlights |
|---|---|
| **Unified Discovery & Custom Sources** | Search Hongguo, Xifan, Hema, and custom sources in one interface; browse categories, charts, search suggestions, share-link / 19-digit ID resolution, prequel/sequel lookup, and batch import/export of custom sources (including Apple CMS V10 XML & HLS). |
| **Native Streaming & Immersive Mode** | Multi-node edge racing across 26 device profiles (with 5-host anonymous registration failover), progressive 512 MB LRU media cache, low-latency streaming PCM audio fallback, background-thread CPU sharpen & Anime4K 2×, **multi-episode grouping ("多集合一") & continuous group-movie playback**, 0.25×–4× playback speed, per-drama skip intro/outro, official PNG danmaku emojis, lights-off mode, 5 vertical fit modes (including ambient blur), stealth mini-window on both Player & Immersive pages, locked-series episode auto-advance, and an immersive right-side **Details & Reviews / Comments** drawer. |
| **Optional Hongguo Account Sync** | QR code (auto-polling), SMS (+MFA), and isolated auto-capturing Web Login window; automatic App profile nickname & avatar enrichment; cloud watch progress & history upsert/sync (with anti-resurrection filtering, optional local+cloud removal prompt, and verified single/batch cloud history deletion), official bookmark folders, likes, reservations, messages, comments, danmaku, and creator follows. |
| **Multi-Threaded Download & Merge** | Chunked HTTP Range concurrent downloads with CDN failover & post-processing backpressure, quality selection, configurable 1–8 concurrent codec unification (`H.264` / `HEVC` / `Auto`) with **GPU hardware acceleration & encoder detection** (`NVENC` / `AMF` / `QSV` / `MediaFoundation` / `VideoToolbox` / `VAAPI` + CPU fallback), standalone & synced danmaku export (with live progress, pause/resume/cancel, and folder open), broken-link relink, NAS export, and smart fast / GPU-accelerated compatible full-series MP4 merging with **pre-merge missing-episode inspection & synchronized `.danmaku.json` merging**. |
| **Cross-Platform Desktop Integration** | Independent always-on-top OS Picture-in-Picture window, landscape/portrait layouts, window opacity & mouse click-through, native global Boss Key & passthrough hotkeys (Linux X11 / Windows `RegisterHotKey` / macOS Carbon), native system tray icon (AppIndicator / Win32 / NSStatusBar), single-instance lock, stealth mini-window, keep-awake, PNG screenshots, and one-click Playback Diagnostics. |
| **Trilingual UI & Updates** | Auto-follows system locale (**Simplified Chinese / Traditional Chinese / English**) with cached dynamic translation (`hg-core::i18n`), plus in-app update checks with official mirror (`jaoktom.cv`) and GitHub Release downloads, including macOS unsigned self-replace and Windows portable replacement. |

---

## Performance Benchmarks

Measured on Linux arm64 (Node `v22.23.1` vs Rust release profile, 3-round medians; reproducible via `node rust/bench-system-compare.mjs`):

| Workload | Original JS | Rust Edition | Speedup / Result |
|---|---:|---:|---:|
| Danmaku signing (`X-Gorgon` / `X-Ladon` / `X-Argus`, 5k calls) | 463.46 ms | **33.81 ms** | **13.71×** |
| Episode range parsing (21 ranges × 50k) | 52.35 ms | **9.78 ms** | **5.35×** |
| Watch history grouping & sequel matching (500 × 200 rows) | 1,756.05 ms | **652.73 ms** | **2.69×** |
| 24 MiB multi-chunk HTTP Range download (3 × 2 MiB, SHA-256 verified) | 31.18 ms (`769.7 MB/s`) | **14.77 ms (`1,624.7 MB/s`)** | **2.11×** |
| Search normalization / ranking / dedupe (2.5k × 500 rows) | 514.27 ms | **393.76 ms** | **1.31×** |
| Background-thread CPU Sharpen (640×360 RGBA) | *(WebGPU only)* | **905.6 FPS** | Real-time CPU |
| Background-thread CPU Anime4K 2× + Sharpen (→ 1280×720) | *(WebGPU only)* | **174.5 FPS** | Real-time CPU |
| `hg-gui` full desktop cold start & Peak RSS (Xvfb, 5 frames) | *(no local Electron bin)* | **1.44 s · 139.7 MB** | Native single binary |

See [docs/rust-rewrite/BENCHMARKS.md](docs/rust-rewrite/BENCHMARKS.md) and [docs/rust-rewrite/PENDING_AUDIT.md](docs/rust-rewrite/PENDING_AUDIT.md) for full methodology and verification details.

---

## Workspace Architecture

The pure-Rust rewrite lives under [`rust/`](rust/) and is organized into 10 modular crates with zero Node.js or Electron runtime dependencies:

```text
rust/crates/
├── hg-gui       # Native eframe/egui desktop UI, independent OS PiP, progressive media & audio engine
├── hg-desktop   # Cross-platform global hotkeys, native system tray, auto-cookie web login, updaters, stealth & shell
├── hg-core      # Settings, atomic store, bundled SQLite, legacy Electron migration, trilingual i18n, history & library models
├── hg-sources   # Hongguo / Xifan / Hema / custom CMS V10 adapters, 26 device profiles, Medusa/V5/openhongguo signing
├── hg-media     # Quality selection, stream LRU cache, HLS remux, 1–8 concurrent codec transcoding, DLNA casting, danmaku
├── hg-download  # Download queue, parallel HTTP Range downloader, CENC decryption, merge runner, NAS export & sidecars
├── hg-account   # Encrypted session store, QR / SMS / Web login, cloud history delete & verification, favorites, comments
├── hg-net       # ProxyManager (system / custom / direct), startup fallback, credential redaction & guarded HTTP transport
├── hg-server    # Standalone pure-Rust HTTP API & Web static server (std TCP, Range streaming, token auth)
└── hg-bench     # Reproducible algorithm, SQLite, Range download & CPU enhancement benchmark harness
```

---

## Download & Install

> [!IMPORTANT]
> - **Recommended — Official Download Page:** **[https://jaoktom.cv/](https://jaoktom.cv/)** *(Fast mirror CDN + direct links for all 4 platforms)*
> - **Backup — GitHub Releases:** **[Latest Release Assets](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest)** · [All Releases](https://github.com/ShuaiLeiLu/honguo-desktop/releases) *(Includes `SHA256SUMS.txt`)*

All four-platform packages are built via GitHub Actions (unsigned / unnotarized):

| Platform | Download | Package Format & Notes |
|---|---|---|
| **Apple Silicon Mac** (M1–M4, macOS 13+) | **[Official Site](https://jaoktom.cv/)** · [GitHub](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `DMG` / `ZIP` (`mac-arm64`), unsigned; see First Launch below |
| **Intel Mac** (x64, macOS 13+) | **[Official Site](https://jaoktom.cv/)** · [GitHub](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `DMG` / `ZIP` (`mac-x64`), unsigned; see First Launch below |
| **Windows x64** | **[Official Site](https://jaoktom.cv/)** · [GitHub](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `Installer` / `Portable ZIP`, unsigned EXE |
| **Linux x64** | **[Official Site](https://jaoktom.cv/)** · [GitHub](https://github.com/ShuaiLeiLu/honguo-desktop/releases/latest) | `AppImage`, mark executable before running |

> **Android Phone APK / Android TV:** Please download from [N3urda/hongguoTV](https://github.com/N3urda/hongguoTV) (independently maintained; not included in this repository's four-platform releases).

### First Launch Tips

> [!WARNING]
> **macOS (Unsigned / Unnotarized Builds)**
>
> macOS may warn that the app is "damaged" or from an "unidentified developer" on first launch:
> 1. Open the `.dmg` and drag **红果短剧.app** into **Applications**.
> 2. Run in Terminal:
>    ```sh
>    xattr -cr /Applications/红果短剧.app
>    ```
> 3. Launch from Applications. If prompted again, allow it in **System Settings → Privacy & Security**.

- **Windows**: If Microsoft Defender SmartScreen warns on the unsigned EXE, click **More info → Run anyway**.
- **Linux**: `chmod +x Hongguo-*.AppImage && ./Hongguo-*.AppImage`

---

## Build from Source

### Prerequisites

- **Rust stable toolchain** (`cargo` / `rustc`, edition 2021)
- **FFmpeg & FFprobe** on `PATH` (or bundled via platform packaging scripts)
- **Linux build libraries**: `pkg-config`, `libx11-dev`, `libxcursor-dev`, `libxi-dev`, `libxrandr-dev`, `libgl1-mesa-dev`, `libegl1-mesa-dev`, `libwayland-dev`, `libxkbcommon-dev`, `libdbus-1-dev`, `libgtk-3-dev`

### Run & Test (Rust Edition)

```sh
git clone https://github.com/ShuaiLeiLu/honguo-desktop.git
cd honguo-desktop/rust

# Run the native desktop application (release mode recommended)
cargo run --release -p hg-gui

# Run the standalone Rust HTTP server
cargo run --release -p hg-server

# Run the full workspace test suite (656 tests)
cargo test --workspace --offline

# Run format, lint, and hygiene checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline
bash scripts/check-hygiene.sh
```

### Run Benchmarks

```sh
cd rust && cargo build --release --offline -p hg-bench -p hg-gui
cd .. && node rust/bench-system-compare.mjs
```

<details>
<summary>Original Electron + React Edition (Legacy Reference)</summary>

The original Electron codebase (requires Node.js 22.12+) remains in the repository root for side-by-side behavior and benchmark verification:

```sh
npm ci
npm run dev
```

For packaging workflows, FFmpeg/x264 GPLv3 corresponding sources, and cloud release procedures, see [docs/RELEASING.md](docs/RELEASING.md) and [`rust/scripts/`](rust/scripts/).

</details>

---

## Keyboard Shortcuts

| Key | Action |
|---|---|
| `Space` | Play / Pause (`Shift + Space` hold for 2× speed) |
| `←` / `→` | Seek backward / forward 5 seconds |
| `↑` / `↓` | Previous / Next episode (or previous / next series in Immersive Mode) |
| `A` | Toggle auto-play next |
| `S` / `D` | Decrease / Increase playback speed (configurable step, default `0.25×`) |
| `F` | Toggle fullscreen |
| `M` | Toggle mute |
| `Esc` | Exit PiP / portrait fill-window mode or close dialogs |

All playback shortcuts, the global Boss Key, and the Mouse Passthrough hotkey can be customized in **Settings**.

---

## Preview

![Hongguo Drama discover view](docs/screenshots/macos-v9.9.1-discover.png)

---

## FAQ

- **Will my existing Electron data be preserved?**
  Yes. On first launch, the Rust edition automatically detects legacy Electron `userData` (`hongguo-downloader`), copies whitelisted files (`data.json`, `data.playback.json`, `hongguo.db` with matching `-wal`/`-shm`, `account-session.json`, `source-packs.json`, `danmaku-client.json`) atomically, and leaves original Electron files untouched.
- **Where is application data stored?**
  - **macOS**: `~/Library/Application Support/hongguo-drama-rust/` (auto-migrates from `~/Library/Application Support/hongguo-downloader/`)
  - **Windows Installer**: `%APPDATA%\hongguo-drama-rust\` (auto-migrates from `%APPDATA%\hongguo-downloader\`)
  - **Windows Portable**: `data\` next to the executable
  - **Linux**: `~/.local/share/hongguo-drama-rust/` (auto-migrates from `~/.config/hongguo-downloader/`)
  - Override anytime with `HG_GUI_DATA_DIR`.
- **Why are some episodes locked or unavailable?**
  Availability and resolution depend on upstream sources. This client never bypasses paywalls or unlocks paid episodes.
- **How do I report an issue?**
  Open an [Issue](https://github.com/ShuaiLeiLu/honguo-desktop/issues) with your version, OS/arch, source, reproduction steps, and error message (strip cookies, proxy credentials, and personal paths).

---

## Disclaimer

This project is an unofficial desktop client independently maintained for learning, research, and personal technical exchange. It is not affiliated with, sponsored by, endorsed by, or officially authorized by Hongguo Drama or its operators.

- **Third-Party Content**: Videos, images, and metadata are fetched from third-party interfaces controlled by their respective platforms. All copyrights belong to their respective owners. This project's open-source license applies strictly to its source code.
- **Usage Boundaries**: Comply with applicable laws and platform terms of service. Do not use this project to bypass paywalls/DRM or for unauthorized redistribution or commercial use.
- **Warranty**: Provided "as is" without warranty of any kind. If you are a rights holder and believe this project infringes your rights, please open an [Issue](https://github.com/ShuaiLeiLu/honguo-desktop/issues) with details and proof of ownership.

---

## License & Credits

Licensed under **[GPL-3.0](LICENSE)**.

- **Original Project**: Refactored from **[jackotom/hongguo-drama](https://github.com/jackotom/hongguo-drama)** (Electron + React desktop edition).
- **Upstream Projects & Algorithms**: [327044572/hongguo-downloader](https://github.com/327044572/hongguo-downloader), [zhenyong97/hongguo-downloader](https://github.com/zhenyong97/hongguo-downloader), [N3urda/hongguoTV](https://github.com/N3urda/hongguoTV), [woshishiq1/drpys](https://github.com/woshishiq1/drpys), [Hululu007/drpy-node](https://github.com/Hululu007/drpy-node).
- **Notices & Contributors**: See [NOTICE](NOTICE), [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md), [src/native/licenses/NOTICE.txt](src/native/licenses/NOTICE.txt), and [CONTRIBUTORS.md](CONTRIBUTORS.md).
